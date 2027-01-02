//! The side of the browser. What arrives here may come from a process that a page
//! has taken over.

use crate::flow::{Flow, Piece, Taken};
use crate::handover::Passage;
use crate::lock;
use crate::messages::{
    self, Answer, ArchiveQuestion, Ask, Controlled, FileQuestion, Id, MAX_BODY, PIECE, PortNews, Question,
    SocketNews, StreamNews, Tell,
};
use crate::rules::Rules;
use spook_engine::Services;
use spook_ipc::{Channel, Error as Failure, Handle, Sender, VERSION};
use spook_net::policies::{Policies, Space};
use spook_net::{
    Contents, ContentsBuilder, Control, Controller, Error, Event, EventStream, Inside, Lent, Loading,
    Message, Mode, News, Received, Reply, Request, Response, Rest, Said, Socket, StreamMessage,
    StreamNews as StreamEvent, Url, Writer, ports,
};
use std::collections::{HashMap, VecDeque};
use std::fmt;
use std::io;
use std::os::fd::AsFd;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, channel};
use std::sync::{Arc, Mutex, OnceLock};

/// How many things of one kind a process can have going on. Pages with more than
/// this would not work anyway.
const MAX_OPEN: usize = 100_000;
/// Files need a thread each.
const MAX_FILES: usize = 200;
/// Pages are only allowed a part of this.
const MAX_AREA: usize = 64 << 20;
/// How much may be unread in a socket at most.
const MAX_UNREAD: usize = 16 << 20;
/// How many calls can go on, each of which has ports of the system.
const MAX_CALLS: usize = 1024;
/// No packet can be longer.
const MAX_PACKET: usize = 1 << 16;
/// How long all names in a directory can be together, as they go in one message.
const MAX_NAMES: usize = 16 << 20;

type Shared<T> = Arc<Mutex<T>>;

/// Answers what the process at the other end asks for, until it is gone or breaks
/// the rules. In that case it has to be ended. This blocks, and what goes on
/// stops afterwards, except for what a page wanted to outlive it.
pub fn serve(channel: Channel, services: Services, rules: Rules) -> Failure {
    let Channel { sender, mut receiver } = channel;
    let mut server = match Server::start(sender, services, rules) {
        Ok(server) => server,
        Err(error) => return error.into(),
    };
    loop {
        let result = receiver.receive().and_then(|(ask, handles)| {
            if !handles.is_empty() {
                return Err(Failure::Broken("pages have no files to give away"));
            }
            server.follow(ask)
        });
        if let Err(error) = result {
            server.end();
            return error;
        }
    }
}

/// A message, the body that goes before it, and an open file that comes with it.
struct Out {
    body: Vec<u8>,
    tell: Tell,
    file: Option<Handle>,
}

/// Never waits for the other process, however long that does not read. Once it
/// is gone, nothing goes anywhere.
#[derive(Clone)]
struct Outbox(mpsc::Sender<Out>);

impl Outbox {
    /// Returns whether anyone could still hear it.
    fn say(&self, tell: Tell) -> bool {
        self.say_with(Vec::new(), tell)
    }

    fn say_with(&self, body: Vec<u8>, tell: Tell) -> bool {
        self.0.send(Out { body, tell, file: None }).is_ok()
    }

    fn answer(&self, id: Id, answer: Answer) {
        self.say(Tell::Answer(id, answer));
    }
}

fn write(mut sender: Sender, inbox: &mpsc::Receiver<Out>) {
    for Out { body, tell, file } in inbox {
        let parts = body.chunks(PIECE).try_for_each(|part| sender.send(&Tell::Part(part.to_vec()), &[]));
        let handles: Vec<_> = file.iter().map(AsFd::as_fd).collect();
        if parts.and_then(|()| sender.send(&tell, &handles)).is_err() {
            return;
        }
    }
}

struct Server {
    services: Services,
    rules: Rules,
    out: Outbox,
    /// What has to do with the disk is done one after the other elsewhere.
    disk: mpsc::Sender<DiskJob>,
    /// The same for files of the user, which may be far away. Nothing until there are some.
    lent: Option<mpsc::Sender<(Id, u64, FileQuestion)>>,
    /// The parts of the next message.
    body: Vec<u8>,
    /// What comes before that, if it is partly in files, and of how many
    /// parts it is, and how much is in memory.
    contents: (ContentsBuilder, usize, usize),
    is_watching: bool,
    loads: Shared<HashMap<Id, Load>>,
    files: Shared<HashMap<Id, Arc<Flow>>>,
    turns: Shared<Turns>,
    next_turn: Arc<AtomicU64>,
    sockets: HashMap<Id, Socket>,
    received: Shared<HashMap<Id, Received>>,
    streams: HashMap<Id, EventStream>,
    unread: Shared<HashMap<Id, VecDeque<StreamMessage>>>,
    ports: HashMap<Id, OpenPorts>,
    /// The nearest place that a page came from. Others cannot say that they are nearer.
    nearest: Shared<Space>,
}

/// Ports of a call, and the packets that the page has not read.
struct OpenPorts {
    ports: ports::Ports,
    unread: Shared<VecDeque<ports::Arrived>>,
    /// How much the page has read of the first of them.
    read: usize,
}

#[derive(Default)]
struct Load {
    /// Nothing if it only just started.
    loading: Option<Loading>,
    is_kept: bool,
    /// Whether a service worker answered.
    is_made: bool,
}

enum DiskJob {
    Question(Id, Question),
    Write(String, String),
    Forget(String),
}

type Turns = HashMap<Id, Turn>;

/// What a service worker in the other process still has to say.
enum Turn {
    /// Comes with the number of the load.
    Waiting(Id, Reply),
    Writing(Writer),
    /// Something that it said is being passed on.
    Busy,
}

fn is_full<T>(all: &HashMap<Id, T>, id: Id) -> Result<(), Failure> {
    if all.contains_key(&id) {
        return Err(Failure::Broken("a number is in use"));
    }
    if all.len() >= MAX_OPEN {
        return Err(Failure::Broken("too much goes on at once"));
    }
    Ok(())
}

impl Server {
    fn start(sender: Sender, services: Services, rules: Rules) -> io::Result<Self> {
        let (out, inbox) = channel();
        let out = Outbox(out);
        let has_archives = services.archives.is_some();
        out.say(Tell::Hello { version: VERSION, keeps_data: services.browser.keeps_data(), has_archives });
        std::thread::Builder::new().name("to pages".into()).spawn(move || write(sender, &inbox))?;
        let (disk, jobs) = channel();
        let (own, outbox, all) = (services.clone(), out.clone(), rules.clone());
        std::thread::Builder::new().name("files of pages".into()).spawn(move || {
            jobs.into_iter().for_each(|job| follow_on_disk(job, &own, &all, &outbox));
        })?;
        Ok(Self {
            services,
            rules,
            out,
            disk,
            lent: None,
            body: Vec::new(),
            contents: Default::default(),
            is_watching: false,
            loads: Arc::default(),
            files: Arc::default(),
            turns: Arc::default(),
            next_turn: Arc::default(),
            sockets: HashMap::new(),
            received: Arc::default(),
            streams: HashMap::new(),
            unread: Arc::default(),
            ports: HashMap::new(),
            nearest: Arc::new(Mutex::new(Space::Public)),
        })
    }

    fn end(self) {
        let loads = std::mem::take(&mut *lock(&self.loads));
        for load in loads.into_values().filter(|load| load.is_kept) {
            if let Some(loading) = load.loading {
                loading.detach();
            }
        }
        for file in lock(&self.files).values() {
            file.hear(Taken::Stop);
        }
        // Requests that wait for a service worker of that process fail.
        let turns = std::mem::take(&mut *lock(&self.turns));
        drop(turns);
    }

    fn follow(&mut self, ask: Ask) -> Result<(), Failure> {
        let has_use_for_body = matches!(
            ask,
            Ask::Part(_)
                | Ask::PartOfFile { .. }
                | Ask::Load { has_body: true, .. }
                | Ask::Question(_, Question::LeaveBody(_))
                | Ask::SendToSocket { .. }
                | Ask::WriteArea(_)
        );
        let can_be_files = matches!(
            ask,
            Ask::Part(_)
                | Ask::PartOfFile { .. }
                | Ask::Load { has_body: true, .. }
                | Ask::Question(_, Question::LeaveBody(_))
        );
        if !has_use_for_body && !self.body.is_empty() || !can_be_files && self.contents.1 > 0 {
            return Err(Failure::Broken("nothing belongs to a body"));
        }
        match ask {
            Ask::Part(part) => {
                if part.len() > PIECE || self.contents.2 + self.body.len() + part.len() > MAX_BODY {
                    return Err(Failure::Broken("a body is too long"));
                }
                self.body.extend(part);
            }
            Ask::PartOfFile { number, start, size } => {
                if self.contents.1 >= MAX_OPEN {
                    return Err(Failure::Broken("a body has too many parts"));
                }
                let Some(part) = self.rules.lent.part(number, start, size) else {
                    return Err(Failure::Broken("the user did not give this to a page"));
                };
                let (contents, count, size) = &mut self.contents;
                *size += self.body.len();
                contents.bytes().append(&mut self.body);
                contents.add(&part);
                *count += 1;
            }
            Ask::EndFile(number) => self.rules.lent.end(number),
            Ask::Load { id, request, has_body, controller } => {
                return self.load(id, *request, has_body, controller);
            }
            Ask::StopLoad(id) => {
                let load = lock(&self.loads).remove(&id);
                drop(load);
            }
            Ask::KeepLoad(id) => {
                if let Some(load) = lock(&self.loads).get_mut(&id) {
                    load.is_kept = true;
                }
            }
            Ask::TookFile(id, bytes) => {
                if let Some(file) = lock(&self.files).get(&id) {
                    file.hear(Taken::Bytes(bytes));
                }
            }
            Ask::StopFile(id) => {
                if let Some(file) = lock(&self.files).get(&id) {
                    file.hear(Taken::Stop);
                }
            }
            Ask::Said(turn, said) => self.hear(turn, said)?,
            Ask::Preconnect { url, place, with_credentials, reach } => {
                let place = self.rules.place(place);
                self.services.network.preconnect(&url, Some(&place), with_credentials, reach);
            }
            Ask::PrepareName { url, place } => {
                self.services.network.prepare_name(&url, Some(&self.rules.place(place)));
            }
            Ask::OpenSocket { id, request, origin, protocols, mut limits } => {
                is_full(&self.sockets, id)?;
                if !matches!(request.url.scheme(), "ws" | "wss") {
                    return Err(Failure::Broken("this is no address of a socket"));
                }
                limits.max_unread = limits.max_unread.min(MAX_UNREAD);
                let (out, received, noted) = (self.out.clone(), self.received.clone(), Noted::of(&request));
                let tell = move |news| hear_of_socket(id, news, &out, &received, &noted);
                let request = self.placed(Request { controller: Control::Nobody, ..*request });
                let asks = request.client.as_ref().map(|client| client.origin().ascii_serialization());
                let origin = if asks.as_ref() == Some(&origin) || self.rules.has_files() {
                    origin
                } else {
                    "null".into()
                };
                let network = &self.services.network;
                let socket = network.open_socket(request, origin, protocols, limits, Box::new(tell));
                self.sockets.insert(id, socket);
            }
            Ask::SendToSocket { id, is_text } => {
                let body = std::mem::take(&mut self.body);
                let message = if is_text { Message::Text(text(body)?) } else { Message::Binary(body) };
                if let Some(socket) = self.sockets.get(&id) {
                    socket.send(message);
                }
            }
            Ask::CloseSocket(id, reason) => {
                if let Some(socket) = self.sockets.get(&id) {
                    socket.close(reason);
                }
            }
            Ask::TookFromSocket(id, bytes) => {
                if let Some(socket) = self.sockets.get(&id) {
                    socket.taken(bytes);
                }
            }
            Ask::KeepCookies(id) => {
                let received = lock(&self.received).remove(&id);
                if let Some(received) = received {
                    received.keep();
                }
            }
            Ask::DropSocket(id) => {
                self.sockets.remove(&id);
                lock(&self.received).remove(&id);
            }
            Ask::Listen { id, request } => {
                is_full(&self.streams, id)?;
                lock(&self.unread).insert(id, VecDeque::new());
                let (out, unread, noted) = (self.out.clone(), self.unread.clone(), Noted::of(&request));
                let tell = move |news| hear_of_stream(id, news, &out, &unread, &noted);
                let out = self.out.clone();
                let ended = move |load| _ = out.say(Tell::StreamEnded(id, Box::new(load)));
                let request = self.placed(Request { controller: Control::Nobody, ..*request });
                let stream = if self.may_load(&request) {
                    self.services.network.listen(request, Box::new(ended), Box::new(tell))
                } else {
                    self.out.say(Tell::Stream(id, StreamNews::Failed));
                    EventStream::new(Loading::new(|| ()))
                };
                self.streams.insert(id, stream);
            }
            Ask::TookFromStream(id) => {
                let message = lock(&self.unread).get_mut(&id).and_then(VecDeque::pop_front);
                drop(message);
            }
            Ask::DropStream(id) => {
                self.streams.remove(&id);
                let unread = lock(&self.unread).remove(&id);
                drop(unread);
            }
            Ask::OpenPorts(id, settings) => self.open_ports(id, *settings)?,
            Ask::FindAddress { id, number, host, port } => {
                if let Some(open) = self.ports.get(&id) {
                    open.ports.follow(ports::Order::Find { number, host, port });
                }
            }
            Ask::SendPacket { id, from, to, bytes } => {
                if bytes.len() > MAX_PACKET {
                    return Err(Failure::Broken("a packet is too long"));
                }
                if let Some(open) = self.ports.get(&id) {
                    open.ports.follow(ports::Order::Send { from, to, bytes });
                }
            }
            Ask::TookPackets(id, length) => {
                if let Some(open) = self.ports.get_mut(&id) {
                    let mut unread = lock(&open.unread);
                    open.read = open.read.saturating_add(length);
                    while let Some(packet) = unread.pop_front_if(|packet| packet.bytes.len() <= open.read) {
                        open.read -= packet.bytes.len();
                    }
                    if unread.is_empty() {
                        open.read = 0;
                    }
                }
            }
            Ask::ClosePorts(id) => _ = self.ports.remove(&id),
            Ask::WatchCookies => {
                if !std::mem::replace(&mut self.is_watching, true) {
                    let out = self.out.clone();
                    self.services.cookies.watch(Box::new(move || out.say(Tell::CookiesChanged)));
                }
            }
            Ask::WriteArea(key) => {
                let body = std::mem::take(&mut self.body);
                if body.len() > MAX_AREA {
                    return Err(Failure::Broken("a page stores more than it may"));
                }
                self.on_disk(DiskJob::Write(key, text(body)?))?;
            }
            Ask::ForgetArea(key) => self.on_disk(DiskJob::Forget(key))?,
            Ask::Question(id, Question::File(number, question)) => self.ask_for_file(id, number, question)?,
            Ask::Question(id, Question::LeaveBody(to)) => {
                let body = self.take_contents();
                let number = self.rules.handover.keep_body(to, body);
                self.out.answer(id, Answer::Number(number));
            }
            Ask::Question(id, question) => return self.answer(id, question),
        }
        Ok(())
    }

    fn on_disk(&self, job: DiskJob) -> Result<(), Failure> {
        // It only ends before this if it broke.
        self.disk.send(job).map_err(|_| Failure::System(io::Error::other("storage does not work")))
    }

    fn ask_for_file(&mut self, id: Id, number: u64, question: FileQuestion) -> Result<(), Failure> {
        if matches!(question, FileQuestion::Read { size, .. } if size > PIECE as u64) {
            return Err(Failure::Broken("this is too much of a file at once"));
        }
        let jobs = match &self.lent {
            Some(jobs) => jobs,
            None => {
                let (jobs, inbox) = channel();
                let (lent, out) = (self.rules.lent.clone(), self.out.clone());
                let work = move || {
                    for (id, number, question) in inbox {
                        let (bytes, answer) = read_lent(&lent, number, question);
                        out.say_with(bytes, Tell::Answer(id, answer));
                    }
                };
                std::thread::Builder::new().name("files for pages".into()).spawn(work)?;
                self.lent.insert(jobs)
            }
        };
        jobs.send((id, number, question)).map_err(|_| io::Error::other("files cannot be read").into())
    }

    fn answer(&self, id: Id, question: Question) -> Result<(), Failure> {
        let cookies = &self.services.cookies;
        let at = |place| self.rules.place(Some(place));
        // Nobody has cookies there.
        let known = |url: Url| if self.rules.knows(&url) { Some(url) } else { Url::parse("data:,").ok() };
        self.out.answer(
            id,
            match question {
                Question::CookieText(url, place) => {
                    Answer::Text(known(url).map_or_else(String::new, |url| cookies.text(&url, &at(place))))
                }
                Question::Cookies(url, place) => {
                    Answer::Cookies(known(url).map_or_else(Vec::new, |url| cookies.list(&url, &at(place))))
                }
                Question::SetCookie(url, place, text) => {
                    Answer::Flag(known(url).is_some_and(|url| cookies.set(&url, &at(place), &text)))
                }
                Question::CookieChanges(whose, mut seen) => {
                    let whose: Vec<_> =
                        whose.into_iter().filter_map(|(url, place)| Some((known(url)?, at(place)))).collect();
                    let changes = cookies.changes(&whose, &mut seen);
                    Answer::Changes(changes, seen)
                }
                Question::StorageToClear => {
                    Answer::Names(self.services.network.storage_to_clear(&|key| self.rules.has_key(key)))
                }
                Question::NoteChallenge(url) => {
                    let has_asked = self.rules.challenges.has(&url, None);
                    Answer::Flag(has_asked && self.services.browser.note_challenge(&url))
                }
                question @ (Question::Area(_)
                | Question::AreaSizes
                | Question::Finish
                | Question::File(..)
                | Question::LeaveBody(_)
                | Question::Archive(..)) => {
                    return self.on_disk(DiskJob::Question(id, question));
                }
            },
        );
        Ok(())
    }

    /// Opens ports. All rules about what goes through them are there, and go by what is
    /// true and not by what the page says.
    fn open_ports(&mut self, id: Id, settings: ports::Settings) -> Result<(), Failure> {
        is_full(&self.ports, id)?;
        if self.ports.len() >= MAX_CALLS {
            self.out.say(Tell::Ports(id, PortNews::Gathered));
            return Ok(());
        }
        let nearest = if self.rules.has_files() { Space::Loopback } else { *lock(&self.nearest) };
        let settings = ports::Settings {
            space: settings.space.min(nearest),
            shows_addresses: settings.shows_addresses && self.rules.addresses.may_know(),
            ..settings
        };
        let (out, unread) = (self.out.clone(), Shared::<VecDeque<ports::Arrived>>::default());
        let kept = unread.clone();
        let tell = move |news| {
            let news = match news {
                ports::News::Own(own) => PortNews::Own(own),
                ports::News::Problem { url, code, text } => PortNews::Problem { url, code, text },
                ports::News::Gathered => PortNews::Gathered,
                ports::News::Found { number, address } => PortNews::Found { number, address },
                ports::News::Packet(packet) => {
                    let (from, to, bytes) = (packet.from, packet.to, packet.bytes.clone());
                    // It counts as unread until the page says that it has read it.
                    lock(&kept).push_back(packet);
                    PortNews::Packet { from, to, bytes }
                }
            };
            out.say(Tell::Ports(id, news));
        };
        let ports = self.services.network.open_ports(settings, Box::new(tell));
        self.ports.insert(id, OpenPorts { ports, unread, read: 0 });
        Ok(())
    }

    fn may_load(&self, request: &Request) -> bool {
        request.url.scheme() != "file" || self.rules.has_files()
    }

    /// Whether this asks for a whole page.
    fn is_page(&self, request: &Request) -> bool {
        request.mode == Mode::Navigate && request.place.is_none() && !self.rules.has_files()
    }

    /// The same request from where these pages can be.
    fn placed(&self, mut request: Request) -> Request {
        request.client = match (self.is_page(&request), request.client) {
            // The user went there, which only sends what this site has anyway.
            (true, None) => None,
            (_, client) => self.rules.client(client, &request.url),
        };
        if !self.is_page(&request) && request.url.scheme() != "file" {
            request.place = Some(self.rules.place(request.place));
        }
        request
    }

    fn take_contents(&mut self) -> Contents {
        let (mut contents, ..) = std::mem::take(&mut self.contents);
        contents.bytes().append(&mut self.body);
        contents.finish()
    }

    fn load(
        &mut self,
        id: Id,
        request: Request,
        has_body: bool,
        controlled: Controlled,
    ) -> Result<(), Failure> {
        is_full(&lock(&self.loads), id)?;
        let is_page = self.is_page(&request);
        if !is_page && matches!(controlled, Controlled::Here) {
            self.look_inside(&request.url);
        }
        let mut request = self.placed(request);
        let left = request.left_body.take().and_then(|left| self.rules.handover.body(left, &self.rules.home));
        request.body = has_body.then(|| self.take_contents()).or(left);
        if !self.may_load(&request) {
            self.out.say(Tell::End(id, Err(Error::LocalFileBlocked), None));
            return Ok(());
        }
        let answer = request.answer.take();
        if is_page && answer.is_none() && !self.rules.home.has(&request.url) {
            let error = Error::Blocked("pages of another site are for another process".into());
            self.out.say(Tell::End(id, Err(error), None));
            return Ok(());
        }
        request.controller = match controlled {
            Controlled::Unknown => Control::Unknown,
            Controlled::Nobody => Control::Nobody,
            Controlled::Here => Control::By(Arc::new(Elsewhere {
                id,
                out: self.out.clone(),
                turns: self.turns.clone(),
                next: self.next_turn.clone(),
            })),
        };
        lock(&self.loads).insert(id, Load::default());
        let (out, loads) = (self.out.clone(), self.loads.clone());
        let (files, noted) = (self.files.clone(), Noted::of(&request));
        let is_frame = request.mode == Mode::Navigate && !is_page;
        let rules = self.rules.clone();
        let passage = Arc::<OnceLock<Arc<Passage>>>::default();
        let handed = passage.clone();
        let nearest = self.nearest.clone();
        let address = request.url.clone();
        let (mut arrived, mut is_refused) = (None, false);
        let tell = move |event| {
            if let Some(passage) = handed.get() {
                passage.push(event);
                return;
            }
            // Nobody has to wait for what is found out while loading.
            noted.tell(id, &out);
            match event {
                Event::Start(response) if is_page && !rules.home.has(&response.url) => {
                    // What a service worker here makes up is not from there.
                    if lock(&loads).get(&id).is_some_and(|load| load.is_made) {
                        let error = Error::Blocked("a service worker cannot answer for another site".into());
                        out.say(Tell::End(id, Err(error), None));
                        let load = lock(&loads).remove(&id);
                        if let Some(loading) = load.and_then(|load| load.loading) {
                            loading.detach();
                        }
                        return;
                    }
                    let passage = Arc::<Passage>::default();
                    let number = rules.handover.keep(response.url.clone(), passage.clone());
                    passage.push(Event::Start(response));
                    // Whoever starts this either finds the load or this.
                    let _ = handed.set(passage.clone());
                    let load = lock(&loads).remove(&id);
                    if let Some(loading) = load.and_then(|load| load.loading) {
                        passage.set_loading(loading);
                    }
                    out.say(Tell::End(id, Err(Error::Elsewhere(number)), None));
                }
                Event::Start(mut response) => {
                    let is_made = lock(&loads).get(&id).is_some_and(|load| load.is_made);
                    if is_page {
                        // What others said on the way is not for this site.
                        response.before.retain(|(url, _)| rules.home.has(url));
                        rules.note_page(&response.url);
                    } else if is_frame && !is_made && !rules.lets_in(&response) {
                        (*response, is_refused) = (refused(&response, &address), true);
                    }
                    // Only servers can ask that, and service workers say what they like.
                    if is_page && !is_made {
                        rules.challenges.note(&response);
                        let mut nearest = lock(&nearest);
                        *nearest = response.space.max(*nearest);
                    }
                    let rest = response.rest.take();
                    arrived = response.times.arrived.clone();
                    out.say(Tell::Start { id, response, is_file: rest.is_some() });
                    if let Some(rest) = rest {
                        send_file(id, &rest, &out, &files);
                    }
                }
                Event::Sent(bytes) => _ = out.say(Tell::Uploaded(id, bytes)),
                // Headers alone would not keep it from the process.
                Event::Data(_) if is_refused => {}
                Event::Data(data) => {
                    data.chunks(PIECE).for_each(|piece| _ = out.say(Tell::Data(id, piece.to_vec())));
                }
                Event::End(result) => {
                    let count = arrived.as_ref().map(|bytes| bytes.load(Ordering::Relaxed));
                    out.say(Tell::End(id, result, count));
                    let load = lock(&loads).remove(&id);
                    // This runs on what would be stopped.
                    if let Some(loading) = load.and_then(|load| load.loading) {
                        loading.detach();
                    }
                }
            }
        };
        let loading = match answer {
            None => self.services.network.start(request, Box::new(tell)),
            Some(number) => match self.rules.handover.take(number, &self.rules.home, Box::new(tell)) {
                Ok(loading) => loading,
                Err(mut tell) => {
                    tell(Event::End(Err(Error::Network("the answer is not there anymore".into()))));
                    return Ok(());
                }
            },
        };
        // It may be over already, or for another process.
        let over = match (lock(&self.loads).get_mut(&id), passage.get()) {
            (Some(load), _) => load.loading.replace(loading),
            (None, Some(passage)) => {
                passage.set_loading(loading);
                None
            }
            (None, None) => Some(loading),
        };
        drop(over);
        Ok(())
    }

    /// A service worker here answers for a document inside of a page. It can only be of a
    /// site that was here before.
    fn look_inside(&self, url: &Url) {
        if self.rules.knows(url) {
            return;
        }
        let origin = url.origin().ascii_serialization();
        let is_its = |key: &String| {
            self.rules.has_key(key) && key.split_once(' ').is_some_and(|(own, _)| own == origin)
        };
        let mut archives = self.services.archives.iter().flatten();
        if archives.any(|archive| archive.sizes().keys().any(is_its))
            || self.services.areas.sizes().keys().any(is_its)
        {
            self.rules.note_inside(&url.origin());
        }
    }

    /// Passes on what a service worker says.
    fn hear(&self, id: Id, said: Said) -> Result<(), Failure> {
        let out_of_turn = Err(Failure::Broken("a service worker says something out of turn"));
        let turn = {
            let mut turns = lock(&self.turns);
            // Nobody may wait for it any more.
            let Some(turn) = turns.get_mut(&id) else { return Ok(()) };
            // Others may take the lock while a reply is given.
            std::mem::replace(turn, Turn::Busy)
        };
        let left = match (turn, said) {
            (Turn::Waiting(load, reply), Said::Routed(routed)) => Turn::Waiting(load, reply.routed(routed)),
            (Turn::Waiting(load, reply), Said::Race) => Turn::Waiting(load, reply.race()),
            (Turn::Waiting(load, reply), Said::Answer(response)) => {
                // Where that leads, a server answers.
                let leads_on = matches!(response.status, 301 | 302 | 303 | 307 | 308);
                if let Some(load) = lock(&self.loads).get_mut(&load) {
                    load.is_made = !leads_on;
                }
                Turn::Writing(reply.answer(*response))
            }
            (Turn::Writing(writer), Said::Data(data)) => {
                writer.push(data);
                Turn::Writing(writer)
            }
            (last, said) => {
                match (last, said) {
                    (Turn::Waiting(_, reply), Said::Pass) => reply.pass(),
                    (Turn::Waiting(_, reply), Said::Nobody) => reply.nobody(),
                    (Turn::Waiting(_, reply), Said::Fail(reason)) => reply.fail(reason),
                    (Turn::Writing(writer), Said::Fail(reason)) => writer.fail(reason),
                    (Turn::Writing(writer), Said::End) => writer.end(),
                    _ => return out_of_turn,
                }
                let over = lock(&self.turns).remove(&id);
                drop(over);
                return Ok(());
            }
        };
        // It may have been cancelled meanwhile.
        let unwanted = match lock(&self.turns).get_mut(&id) {
            Some(turn) => std::mem::replace(turn, left),
            None => left,
        };
        drop(unwanted);
        Ok(())
    }
}

/// What a page gets to know of a document that does not want to be in there.
fn refused(response: &Response, address: &Url) -> Response {
    let mut left = Response::found(address.clone(), "text/html", Vec::new());
    let says_so = |name: &str| {
        ["content-security-policy", "x-frame-options"].iter().any(|known| name.eq_ignore_ascii_case(known))
    };
    left.headers.extend(response.headers.iter().filter(|(name, _)| says_so(name)).cloned());
    left
}

fn text(body: Vec<u8>) -> Result<String, Failure> {
    String::from_utf8(body).map_err(|_| Failure::Broken("this is no text"))
}

/// Copies of the policies of a document, which find out what it does not allow.
struct Noted {
    own: Option<Arc<Policies>>,
    around: Option<Arc<Policies>>,
}

impl Noted {
    fn of(request: &Request) -> Self {
        Self { own: request.policies.clone(), around: request.around.clone() }
    }

    fn tell(&self, id: Id, out: &Outbox) {
        for (policies, is_around) in [(&self.own, false), (&self.around, true)] {
            if let Some(found) = policies.as_ref().and_then(|policies| policies.noted()) {
                out.say(Tell::Noted { id, is_around, found });
            }
        }
    }
}

fn hear_of_socket(id: Id, news: News, out: &Outbox, received: &Mutex<HashMap<Id, Received>>, noted: &Noted) {
    noted.tell(id, out);
    let news = match news {
        News::Cookies(cookies) => {
            lock(received).insert(id, cookies);
            SocketNews::Cookies
        }
        News::Open { protocol, extensions } => SocketNews::Open { protocol, extensions },
        News::Message(message) => {
            let (body, is_text) = match message {
                Message::Text(text) => (text.into_bytes(), true),
                Message::Binary(bytes) => (bytes, false),
            };
            out.say_with(body, Tell::Socket(id, SocketNews::Message { is_text }));
            return;
        }
        News::Sent(bytes) => SocketNews::Sent(bytes),
        News::Closing => SocketNews::Closing,
        News::Closed(end) => SocketNews::Closed(end),
    };
    out.say(Tell::Socket(id, news));
}

fn hear_of_stream(
    id: Id,
    news: StreamEvent,
    out: &Outbox,
    unread: &Mutex<HashMap<Id, VecDeque<StreamMessage>>>,
    noted: &Noted,
) {
    noted.tell(id, out);
    let news = match news {
        StreamEvent::Open => StreamNews::Open,
        StreamEvent::Message(mut message) => {
            let body = std::mem::take(&mut message.data).into_bytes();
            let (kind, last) = (std::mem::take(&mut message.kind), std::mem::take(&mut message.id));
            let origin = std::mem::take(&mut message.origin);
            // The server has to wait until the page took enough of these.
            if let Some(unread) = lock(unread).get_mut(&id) {
                unread.push_back(message);
            }
            out.say_with(body, Tell::Stream(id, StreamNews::Message { kind, id: last, origin }));
            return;
        }
        StreamEvent::Interrupted => StreamNews::Interrupted,
        StreamEvent::Failed => StreamNews::Failed,
    };
    out.say(Tell::Stream(id, news));
}

/// Sends a file on a thread of its own, as far as somebody reads it.
fn send_file(id: Id, rest: &Rest, out: &Outbox, files: &Shared<HashMap<Id, Arc<Flow>>>) {
    let fail = |reason: &str| _ = out.say(Tell::EndFile(id, Err(reason.to_owned())));
    let Some(mut body) = rest.take() else { return fail("the file is gone") };
    let state = Arc::<Flow>::default();
    {
        let mut files = lock(files);
        if files.len() >= MAX_FILES {
            return fail("too many files are loading");
        }
        files.insert(id, state.clone());
    }
    let (outbox, all) = (out.clone(), files.clone());
    let send = move || {
        state.send(&mut body, |piece| {
            outbox.say(match piece {
                Piece::Data(data) => Tell::File(id, data),
                Piece::Again(size) => Tell::FileAgain(id, size),
                Piece::End(result) => Tell::EndFile(id, result),
            })
        });
        lock(&all).remove(&id);
    };
    if std::thread::Builder::new().name("file".into()).spawn(send).is_err() {
        lock(files).remove(&id);
        fail("there are too many threads");
    }
}

/// Service workers in the process that asks for something.
struct Elsewhere {
    id: Id,
    out: Outbox,
    turns: Shared<Turns>,
    next: Arc<AtomicU64>,
}

impl fmt::Debug for Elsewhere {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Elsewhere({})", self.id)
    }
}

impl Controller for Elsewhere {
    fn ask(&self, request: &Request, reply: Reply) {
        let turn = self.next.fetch_add(1, Ordering::Relaxed);
        let (out, turns) = (self.out.clone(), self.turns.clone());
        reply.on_cancel(move || {
            out.say(Tell::LeaveController(turn));
            let left = lock(&turns).remove(&turn);
            drop(left);
        });
        lock(&self.turns).insert(turn, Turn::Waiting(self.id, reply));
        // If nobody hears this, whoever serves drops the reply, which is a no.
        let has_body = request.body.is_some();
        let request = Request { body: None, ..request.clone() };
        self.out.say(Tell::AskController(self.id, turn, Box::new(request), has_body));
    }
}

/// Reads what the user gave to a page.
fn read_lent(lent: &Lent, number: u64, question: FileQuestion) -> (Vec<u8>, Answer) {
    let answer = || -> io::Result<(Vec<u8>, Answer)> {
        let missing = || io::Error::from(io::ErrorKind::NotFound);
        let answer = match question {
            FileQuestion::Read { start, size } => {
                let part = lent.part(number, start, size).ok_or_else(missing)?;
                return Ok((part.read()?, Answer::Bytes));
            }
            FileQuestion::Look(names) => {
                let inside = lent.get(number).and_then(|folder| folder.look(&names));
                Answer::Inside(match inside {
                    None => None,
                    Some(Inside::Directory) => Some(messages::Inside::Directory),
                    Some(Inside::File(file, modified)) => {
                        lent.lend(file).map(|ticket| messages::Inside::File(ticket, modified))
                    }
                })
            }
            FileQuestion::List(names) => {
                let mut all = lent.get(number).ok_or_else(missing)?.list(&names)?;
                let mut left = MAX_NAMES;
                let fits = |(name, _): &&(String, bool)| {
                    left = left.saturating_sub(name.len() + 8);
                    left > 0
                };
                let count = all.iter().take_while(fits).count();
                all.truncate(count);
                Answer::Listed(all)
            }
        };
        Ok((Vec::new(), answer))
    };
    answer().unwrap_or_else(|error| (Vec::new(), Answer::Failed(error)))
}

fn follow_on_disk(job: DiskJob, services: &Services, rules: &Rules, out: &Outbox) {
    let areas = &services.areas;
    match job {
        DiskJob::Write(key, _) | DiskJob::Forget(key) if !rules.has_key(&key) => {}
        DiskJob::Write(key, text) => areas.write(&key, text),
        DiskJob::Forget(key) => areas.forget(&key),
        DiskJob::Question(id, Question::Area(key)) if !rules.has_key(&key) => {
            out.say_with(Vec::new(), Tell::Answer(id, Answer::LongText));
        }
        DiskJob::Question(id, Question::Area(key)) => {
            out.say_with(areas.read(&key).into_bytes(), Tell::Answer(id, Answer::LongText));
        }
        DiskJob::Question(id, Question::Archive(which, question)) => {
            let archive = services.archives.as_ref().and_then(|all| all.get(usize::from(which)));
            let mut file = None;
            let answer = match archive {
                Some(_) if question.key().is_some_and(|key| !rules.has_key(key)) => {
                    Err(io::ErrorKind::PermissionDenied.into())
                }
                None => Err(io::ErrorKind::NotFound.into()),
                Some(archive) => match question {
                    ArchiveQuestion::Open(key, part) => archive.open(&key, part.as_deref()).map(|opened| {
                        file = Some(opened.into());
                        Answer::File
                    }),
                    ArchiveQuestion::Draft(key) => archive.draft(&key).map(|opened| {
                        file = Some(opened.into());
                        Answer::File
                    }),
                    ArchiveQuestion::Remove(key, part) => {
                        archive.remove(&key, part.as_deref()).map(|()| Answer::Done)
                    }
                    ArchiveQuestion::PutAside(key, part) => {
                        archive.put_aside(&key, part.as_deref()).map(|()| Answer::Done)
                    }
                    ArchiveQuestion::Replace(key) => archive.replace(&key).map(|()| Answer::Done),
                    ArchiveQuestion::Size(key) => Ok(Answer::Size(archive.size(&key))),
                    ArchiveQuestion::Sizes => {
                        let mut sizes = archive.sizes();
                        sizes.retain(|key, _| rules.has_key(key));
                        Ok(Answer::Sizes(sizes))
                    }
                    ArchiveQuestion::Parts(key) => archive.parts(&key).map(Answer::Parts),
                },
            };
            let tell = Tell::Answer(id, answer.unwrap_or_else(Answer::Failed));
            let _ = out.0.send(Out { body: Vec::new(), tell, file });
        }
        DiskJob::Question(id, Question::Finish) => out.answer(id, Answer::Done),
        DiskJob::Question(id, _) => {
            let mut sizes = areas.sizes();
            sizes.retain(|key, _| rules.has_key(key));
            out.answer(id, Answer::AreaSizes(sizes));
        }
    }
}

#[cfg(test)]
mod tests;
